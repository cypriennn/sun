use crate::{
    config::{BrandingConfig, Config, EffectiveConfig, ModelConfig, ProfileSummary},
    domain::{
        Attachment, AttachmentKind, BuiltinTool, Chat, ChatSummary, Message, Role, SearchScope,
        SharedFile, ToolFunctionCall,
    },
    error::AppError,
    markdown,
    schedule::{Job, JobStatus},
    storage::SidebarData,
    web::assets::brand_icon_url,
};
use askama::Template;
use axum::response::Html;
use chrono::{DateTime, Datelike, NaiveDate, SecondsFormat, Utc};
use std::borrow::Cow;

pub struct McpViewItem {
    pub name: String,
    pub enabled: bool,
    pub has_key: bool,
    pub oauth_connected: Option<bool>,
}

pub struct PageView<'a> {
    pub config: &'a Config,
    pub effective: &'a EffectiveConfig,
    pub profiles: &'a [ProfileSummary],
    pub sidebar: &'a SidebarData,
    pub chat: Option<&'a Chat>,
    pub shared_files: &'a [SharedFile],
    pub builtin_tools: &'a [(BuiltinTool, bool)],
    pub mcp_views: &'a [McpViewItem],
    pub models: &'a [ModelConfig],
    pub active_model: Option<&'a str>,
    pub active_reasoning: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "page.html")]
struct PageTemplate<'a> {
    accent: &'a str,
    background: &'a str,
    panel: &'a str,
    font: &'a str,
    brand_name: &'a str,
    brand_icon: &'a str,
    page_title: String,
    welcome_message: &'a str,
    show_version: bool,
    version: &'static str,
    chat_id: &'a str,
    chat_title: &'a str,
    has_chat: bool,
    active_profile_id: &'a str,
    active_profile_name: &'a str,
    profiles: Vec<ProfileOptionView<'a>>,
    temporary_only: bool,
    can_fork: bool,
    estimated_tokens: usize,
    folders: Vec<FolderView<'a>>,
    root_chats: Vec<ChatItemView<'a>>,
    messages: Vec<MessageView<'a>>,
    models: Vec<ModelOptionView<'a>>,
    active_reasoning: &'a str,
    folder_options: Vec<FolderOptionView<'a>>,
    current_folder: &'a str,
    current_folder_scope: &'static str,
    chat_sys_prompt: &'a str,
    shared_files: Vec<SharedFileView<'a>>,
    builtin_tools: Vec<BuiltinToolView>,
    can_schedule: bool,
    auth_enabled: bool,
    mcp_views: &'a [McpViewItem],
    active_mcp_count: usize,
}

#[derive(Template)]
#[template(path = "signed_out.html")]
struct SignedOutTemplate<'a> {
    accent: &'a str,
    background: &'a str,
    panel: &'a str,
    font: &'a str,
    brand_name: &'a str,
    brand_icon: &'a str,
}

#[derive(Template)]
#[template(path = "forbidden.html")]
struct ForbiddenTemplate<'a> {
    accent: &'a str,
    background: &'a str,
    panel: &'a str,
    font: &'a str,
    brand_name: &'a str,
    brand_icon: &'a str,
    auth_enabled: bool,
}

struct ProfileOptionView<'a> {
    id: &'a str,
    name: &'a str,
    selected: bool,
}

#[derive(Template)]
#[template(path = "partials/schedules.html")]
struct SchedulesTemplate<'a> {
    jobs: Vec<ScheduleItemView<'a>>,
}

#[derive(Template)]
#[template(path = "partials/tool_activity.html")]
struct ToolActivityTemplate<'a> {
    name: &'a str,
    arguments: Cow<'a, str>,
    result: Cow<'a, str>,
    running: bool,
}

struct ScheduleItemView<'a> {
    id: &'a str,
    prompt: &'a str,
    status_label: &'static str,
    every_minutes: Option<u32>,
    next_run: Option<String>,
}

struct FolderView<'a> {
    name: &'a str,
    open: bool,
    chats: Vec<ChatItemView<'a>>,
}

struct ChatItemView<'a> {
    id: &'a str,
    title: &'a str,
    active: bool,
    updated_at: u64,
    group_label: Option<Cow<'static, str>>,
}

struct ModelOptionView<'a> {
    id: &'a str,
    display_name: &'a str,
    selected: bool,
    reasoning_json: String,
    default_reasoning: &'a str,
    tags_json: String,
}

struct FolderOptionView<'a> {
    name: &'a str,
    selected: bool,
    search_scope: &'static str,
}

struct SharedFileView<'a> {
    name: &'a str,
    href: String,
    size_label: String,
}

struct BuiltinToolView {
    is_search: bool,
    name: &'static str,
    label: &'static str,
    enabled: bool,
}

struct TimestampView {
    iso: String,
    display: String,
}

struct AttachmentView<'a> {
    name: &'a str,
    href: String,
    is_image: bool,
}

struct MessageView<'a> {
    id: &'a str,
    is_user: bool,
    role_label: &'static str,
    model_name: Option<&'a str>,
    timestamp: Option<TimestampView>,
    reasoning: &'a str,
    tool_calls: Vec<ToolActivityTemplate<'a>>,
    attachments: Vec<AttachmentView<'a>>,
    html: String,
    raw: &'a str,
}

fn render_html<T: Template>(tpl: &T) -> Result<Html<String>, AppError> {
    tpl.render()
        .map(Html)
        .map_err(|err| AppError::Internal(format!("template render failed: {err}")))
}

pub fn render_signed_out(branding: &BrandingConfig) -> Result<Html<String>, AppError> {
    render_html(&SignedOutTemplate {
        accent: branding.safe_accent(),
        background: branding.safe_background(),
        panel: branding.safe_panel(),
        font: branding.safe_font_family(),
        brand_name: branding.name.as_str(),
        brand_icon: brand_icon_url(branding),
    })
}

pub fn render_forbidden(
    branding: &BrandingConfig,
    auth_enabled: bool,
) -> Result<Html<String>, AppError> {
    render_html(&ForbiddenTemplate {
        accent: branding.safe_accent(),
        background: branding.safe_background(),
        panel: branding.safe_panel(),
        font: branding.safe_font_family(),
        brand_name: branding.name.as_str(),
        brand_icon: brand_icon_url(branding),
        auth_enabled,
    })
}

pub fn render_schedules(jobs: &[Job]) -> Result<Html<String>, AppError> {
    let items = jobs
        .iter()
        .map(|job| ScheduleItemView {
            id: &job.id,
            prompt: &job.prompt,
            status_label: match job.status {
                JobStatus::Pending => "Pending",
                JobStatus::Started => "Started (not retried if interrupted)",
                JobStatus::Completed => "Completed · see chats",
                JobStatus::Failed => "Failed",
            },
            every_minutes: job.every_minutes,
            next_run: job.next_run.map(|next| next.to_rfc3339()),
        })
        .collect();
    render_html(&SchedulesTemplate { jobs: items })
}

pub fn render_page(view: &PageView<'_>) -> Result<Html<String>, AppError> {
    let branding = &view.config.branding;
    let brand_name = branding.name.as_str();
    let page_title = match view.chat {
        Some(c) => format!("{} · {brand_name}", c.title),
        None => brand_name.to_owned(),
    };
    let chat_id = view.chat.map(|c| c.id.as_str()).unwrap_or("");
    let chat_title = view.chat.map(|c| c.title.as_str()).unwrap_or("New chat");
    let current_folder = view.chat.and_then(|c| c.folder.as_deref()).unwrap_or("");
    let current_folder_scope = search_scope_value(
        view.sidebar
            .folder_search
            .get(current_folder)
            .copied()
            .unwrap_or_default(),
    );

    let today = Utc::now().date_naive();

    let folders = view
        .sidebar
        .folders
        .iter()
        .map(|folder| FolderView {
            name: folder,
            open: !chat_id.is_empty()
                && view
                    .sidebar
                    .chats
                    .iter()
                    .any(|c| c.folder.as_deref() == Some(folder.as_str()) && c.id == chat_id),
            chats: chat_item_views(
                view.sidebar
                    .chats
                    .iter()
                    .filter(|c| c.folder.as_deref() == Some(folder.as_str())),
                chat_id,
                today,
            ),
        })
        .collect();

    let root_chats = chat_item_views(
        view.sidebar.chats.iter().filter(|c| c.folder.is_none()),
        chat_id,
        today,
    );

    let messages = view
        .chat
        .filter(|chat| chat.messages.iter().any(is_visible_message))
        .map(|chat| {
            chat.messages
                .iter()
                .enumerate()
                .filter(|(_, msg)| is_visible_message(msg))
                .map(|(i, msg)| message_view(&chat.id, msg, &chat.messages[i + 1..]))
                .collect()
        })
        .unwrap_or_default();

    let models = view
        .models
        .iter()
        .map(|model| ModelOptionView {
            id: &model.id,
            display_name: model.display_name(),
            selected: view.active_model == Some(model.id.as_str()),
            reasoning_json: serde_json::to_string(
                model.effective_reasoning_tags(&view.effective.reasoning_tags),
            )
            .unwrap_or_else(|_| "[]".to_owned()),
            default_reasoning: model.default_reasoning.as_deref().unwrap_or(""),
            tags_json: serde_json::to_string(&model.tags.badge_list())
                .unwrap_or_else(|_| "[]".to_owned()),
        })
        .collect();

    let folder_options = view
        .sidebar
        .folders
        .iter()
        .map(|folder| FolderOptionView {
            name: folder,
            selected: current_folder == folder,
            search_scope: search_scope_value(
                view.sidebar
                    .folder_search
                    .get(folder)
                    .copied()
                    .unwrap_or_default(),
            ),
        })
        .collect();

    let shared_files = view
        .shared_files
        .iter()
        .map(|sf| shared_file_view(chat_id, sf))
        .collect();

    let builtin_tools = view
        .builtin_tools
        .iter()
        .filter_map(|&(tool, enabled)| {
            Some(BuiltinToolView {
                is_search: tool == BuiltinTool::Search,
                name: tool.name(),
                label: tool.label()?,
                enabled,
            })
        })
        .collect();

    let profiles = view
        .profiles
        .iter()
        .map(|profile| ProfileOptionView {
            id: &profile.id,
            name: &profile.name,
            selected: profile.id == view.effective.profile_id,
        })
        .collect();

    render_html(&PageTemplate {
        accent: branding.safe_accent(),
        background: branding.safe_background(),
        panel: branding.safe_panel(),
        font: branding.safe_font_family(),
        brand_name,
        brand_icon: brand_icon_url(branding),
        page_title,
        welcome_message: &branding.welcome_message,
        show_version: branding.show_version,
        version: env!("CARGO_PKG_VERSION"),
        chat_id,
        chat_title,
        has_chat: view.chat.is_some(),
        active_profile_id: &view.effective.profile_id,
        active_profile_name: &view.effective.profile_name,
        profiles,
        temporary_only: view.effective.temporary_only,
        can_fork: !view.effective.temporary_only
            && view.effective.allows_tool(BuiltinTool::ForkChat),
        estimated_tokens: view.chat.map_or(0, Chat::estimated_tokens),
        folders,
        root_chats,
        messages,
        models,
        active_reasoning: view.active_reasoning.unwrap_or(""),
        folder_options,
        current_folder,
        current_folder_scope,
        chat_sys_prompt: view
            .chat
            .and_then(|c| c.system_prompt.as_deref())
            .unwrap_or(""),
        shared_files,
        builtin_tools,
        can_schedule: !view.effective.temporary_only
            && view.effective.allows_tool(BuiltinTool::SchedulePrompt),
        auth_enabled: view.config.auth.enabled,
        mcp_views: view.mcp_views,
        active_mcp_count: view.mcp_views.iter().filter(|m| m.enabled).count(),
    })
}

pub(super) fn render_tool_activity(
    call: &ToolFunctionCall,
    output: Option<&str>,
    running: bool,
) -> String {
    tool_activity_template(call, output, running)
        .render()
        .unwrap_or_default()
}

fn tool_activity_template<'a>(
    call: &'a ToolFunctionCall,
    output: Option<&'a str>,
    running: bool,
) -> ToolActivityTemplate<'a> {
    let result = output.unwrap_or(if running {
        "Waiting for result…"
    } else {
        "No result recorded."
    });
    ToolActivityTemplate {
        name: &call.name,
        arguments: tool_preview(&call.arguments),
        result: tool_preview(result),
        running,
    }
}

pub(super) fn tool_preview(text: &str) -> Cow<'_, str> {
    const LIMIT: usize = 4096;
    if text.len() <= LIMIT {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(format!(
            "{}\n… (truncated)",
            &text[..text.floor_char_boundary(LIMIT)]
        ))
    }
}

fn is_visible_message(msg: &Message) -> bool {
    match msg.role {
        Role::User => true,
        Role::Assistant => {
            !msg.content.is_empty() || msg.reasoning.is_some() || !msg.tool_calls.is_empty()
        }
        Role::System | Role::Tool => false,
    }
}

fn search_scope_value(scope: SearchScope) -> &'static str {
    match scope {
        SearchScope::Off => "off",
        SearchScope::Folder => "folder",
        SearchScope::All => "all",
    }
}

fn chat_group_label(updated_at: u64, today: NaiveDate) -> Option<Cow<'static, str>> {
    let date = i64::try_from(updated_at)
        .ok()
        .and_then(DateTime::from_timestamp_millis)?
        .date_naive();
    Some(match (today - date).num_days() {
        ..=0 => Cow::Borrowed("Today"),
        1 => Cow::Borrowed("Yesterday"),
        2..=7 => Cow::Borrowed("Last 7 days"),
        8..=30 => Cow::Borrowed("Last 30 days"),
        _ if date.year() == today.year() => Cow::Owned(date.format("%B").to_string()),
        _ => Cow::Owned(date.format("%B %Y").to_string()),
    })
}

fn chat_item_views<'a>(
    items: impl IntoIterator<Item = &'a ChatSummary>,
    active_chat_id: &str,
    today: NaiveDate,
) -> Vec<ChatItemView<'a>> {
    let mut last_label: Option<Cow<'static, str>> = None;
    items
        .into_iter()
        .map(|item| {
            let label = chat_group_label(item.updated_at, today);
            let group_label = if label != last_label {
                last_label.clone_from(&label);
                label
            } else {
                None
            };
            ChatItemView {
                id: &item.id,
                title: &item.title,
                active: item.id == active_chat_id,
                updated_at: item.updated_at,
                group_label,
            }
        })
        .collect()
}

fn shared_file_view<'a>(chat_id: &str, sf: &'a SharedFile) -> SharedFileView<'a> {
    let prefix = match sf.kind {
        AttachmentKind::Image => "vision · ",
        AttachmentKind::Document => "",
        AttachmentKind::File => "file · ",
    };
    SharedFileView {
        name: &sf.name,
        href: file_href(chat_id, &sf.name),
        size_label: format!("{prefix}{}", format_bytes(sf.size)),
    }
}

fn message_view<'a>(chat_id: &str, msg: &'a Message, following: &'a [Message]) -> MessageView<'a> {
    let is_user = msg.role == Role::User;
    let tool_calls = if is_user {
        Vec::new()
    } else {
        msg.tool_calls
            .iter()
            .map(|call| {
                let output = following
                    .iter()
                    .take_while(|m| m.role == Role::Tool)
                    .find(|m| m.tool_call_id.as_deref() == Some(call.id.as_str()))
                    .map(|m| m.content.as_str());
                tool_activity_template(&call.function, output, false)
            })
            .collect()
    };

    MessageView {
        id: &msg.id,
        is_user,
        role_label: if is_user { "You" } else { "Assistant" },
        model_name: msg.model_name.as_deref(),
        timestamp: format_timestamp(msg.created_at),
        reasoning: msg.reasoning.as_deref().unwrap_or(""),
        tool_calls,
        attachments: msg
            .attachments
            .iter()
            .map(|att| attachment_view(chat_id, att))
            .collect(),
        html: markdown::render(&msg.content),
        raw: &msg.content,
    }
}

fn attachment_view<'a>(chat_id: &str, att: &'a Attachment) -> AttachmentView<'a> {
    AttachmentView {
        name: &att.name,
        href: file_href(chat_id, &att.name),
        is_image: att.kind == AttachmentKind::Image,
    }
}

fn format_timestamp(created_at: u64) -> Option<TimestampView> {
    let dt = i64::try_from(created_at)
        .ok()
        .and_then(DateTime::from_timestamp_millis)?;
    Some(TimestampView {
        iso: dt.to_rfc3339_opts(SecondsFormat::Secs, true),
        display: dt.format("%b %-d, %H:%M").to_string(),
    })
}

fn file_href(chat_id: &str, name: &str) -> String {
    format!("/api/chats/{chat_id}/files/{}", url_encode_segment(name))
}

fn url_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn format_bytes(size: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if size >= MIB {
        format!("{:.1} MB", size as f64 / MIB as f64)
    } else if size >= KIB {
        format!("{:.1} KB", size as f64 / KIB as f64)
    } else {
        format!("{size} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc_ms(year: i32, month: u32, day: u32, hour: u32) -> u64 {
        u64::try_from(
            Utc.with_ymd_and_hms(year, month, day, hour, 0, 0)
                .single()
                .expect("valid UTC datetime")
                .timestamp_millis(),
        )
        .expect("non-negative timestamp")
    }

    #[test]
    fn chat_group_labels_cover_timeline_boundaries() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 13).expect("valid date");
        assert_eq!(
            chat_group_label(utc_ms(2026, 12, 14, 1), today).as_deref(),
            Some("Today")
        );
        assert_eq!(
            chat_group_label(utc_ms(2026, 12, 13, 0), today).as_deref(),
            Some("Today")
        );
        assert_eq!(
            chat_group_label(utc_ms(2026, 12, 12, 23), today).as_deref(),
            Some("Yesterday")
        );
        assert_eq!(
            chat_group_label(utc_ms(2026, 12, 11, 12), today).as_deref(),
            Some("Last 7 days")
        );
        assert_eq!(
            chat_group_label(utc_ms(2026, 12, 6, 0), today).as_deref(),
            Some("Last 7 days")
        );
        assert_eq!(
            chat_group_label(utc_ms(2026, 12, 5, 23), today).as_deref(),
            Some("Last 30 days")
        );
        assert_eq!(
            chat_group_label(utc_ms(2026, 11, 13, 0), today).as_deref(),
            Some("Last 30 days")
        );
        assert_eq!(
            chat_group_label(utc_ms(2026, 11, 12, 23), today).as_deref(),
            Some("November")
        );
        assert_eq!(
            chat_group_label(utc_ms(2025, 12, 31, 23), today).as_deref(),
            Some("December 2025")
        );

        let jan = NaiveDate::from_ymd_opt(2026, 1, 15).expect("valid date");
        assert_eq!(
            chat_group_label(utc_ms(2025, 12, 16, 12), jan).as_deref(),
            Some("Last 30 days")
        );
        assert_eq!(
            chat_group_label(utc_ms(2025, 12, 15, 12), jan).as_deref(),
            Some("December 2025")
        );
    }

    #[test]
    fn chat_item_views_emit_group_label_once_per_bucket() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 13).expect("valid date");
        let chats = [
            ChatSummary {
                id: "c1".to_owned(),
                title: "One".to_owned(),
                profile: None,
                folder: None,
                updated_at: utc_ms(2026, 12, 13, 18),
            },
            ChatSummary {
                id: "c2".to_owned(),
                title: "Two".to_owned(),
                profile: None,
                folder: None,
                updated_at: utc_ms(2026, 12, 13, 9),
            },
            ChatSummary {
                id: "c3".to_owned(),
                title: "Three".to_owned(),
                profile: None,
                folder: None,
                updated_at: utc_ms(2026, 12, 12, 12),
            },
            ChatSummary {
                id: "c4".to_owned(),
                title: "Four".to_owned(),
                profile: None,
                folder: None,
                updated_at: utc_ms(2026, 12, 9, 12),
            },
            ChatSummary {
                id: "c5".to_owned(),
                title: "Five".to_owned(),
                profile: None,
                folder: None,
                updated_at: utc_ms(2026, 12, 8, 12),
            },
        ];

        let items = chat_item_views(&chats, "c2", today);
        let labels: Vec<Option<&str>> = items.iter().map(|i| i.group_label.as_deref()).collect();
        assert_eq!(
            labels,
            vec![
                Some("Today"),
                None,
                Some("Yesterday"),
                Some("Last 7 days"),
                None
            ]
        );
        assert!(!items[0].active && items[1].active);
        assert_eq!(items[0].updated_at, chats[0].updated_at);
    }
}
